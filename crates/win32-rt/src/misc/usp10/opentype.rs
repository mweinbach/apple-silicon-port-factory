// OpenType query behavior adapted from Wine 12.0-rc2
// dlls/gdi32/uniscribe/{shape,opentype}.c, Copyright 2010, 2012
// CodeWeavers, Aric Stewart. LGPL-2.1-or-later.
// GSUB and GPOS layouts follow the OpenType Layout Common Table Formats,
// including coverage, alternate and ligature substitution, single and
// pair positioning, GDEF lookup filtering, and packed device adjustments.
use super::{gdi32, ot_tag, SCRIPT_ANALYSIS, SCRIPT_VISATTR, USP_E_SCRIPT_NOT_IN_FONT};
use crate::types::{E_FAIL, E_INVALIDARG, E_NOTIMPL, E_OUTOFMEMORY, HRESULT};
use std::collections::HashSet;

type Parsed<T> = Result<T, HRESULT>;
const DEFAULT_LANGUAGE: u32 = ot_tag(b"dflt");

// All table offsets are relative to the start of their containing
// structure. Numeric fields are big-endian. OPENTYPE_TAG instead stores
// the four bytes in memory order, as in MS_MAKE_TAG.
#[derive(Clone, Copy)]
struct Table<'a>(&'a [u8]);

impl<'a> Table<'a> {
    fn word(self, offset: usize) -> Parsed<u16> {
        let bytes = self.0.get(offset..offset + 2).ok_or(E_FAIL)?;
        Ok(u16::from_be_bytes([bytes[0], bytes[1]]))
    }

    fn dword(self, offset: usize) -> Parsed<u32> {
        let bytes = self.0.get(offset..offset + 4).ok_or(E_FAIL)?;
        Ok(u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    }

    fn tag(self, offset: usize) -> Parsed<u32> {
        self.dword(offset).map(u32::swap_bytes)
    }

    fn child(self, offset: usize) -> Parsed<Self> {
        if offset == 0 || offset >= self.0.len() {
            return Err(E_FAIL);
        }
        Ok(Self(&self.0[offset..]))
    }

    fn offset(self, at: usize) -> Parsed<Self> {
        self.child(self.word(at)? as usize)
    }

    fn count(self, at: usize, stride: usize) -> Parsed<usize> {
        let n = self.word(at)? as usize;
        self.0.get(at + 2..at + 2 + n * stride).ok_or(E_FAIL)?;
        Ok(n)
    }

    fn element(self, at: usize, index: usize) -> Parsed<u16> {
        if index >= self.count(at, 2)? {
            return Err(E_FAIL);
        }
        self.word(at + 2 + index * 2)
    }

    fn records(self, at: usize) -> Parsed<std::ops::Range<usize>> {
        Ok(0..self.count(at, 6)?)
    }

    fn tagged(self, at: usize, tag: u32) -> Parsed<Option<Self>> {
        for i in self.records(at)? {
            if self.tag(at + 2 + i * 6)? == tag {
                return self.offset(at + 6 + i * 6).map(Some);
            }
        }
        Ok(None)
    }

    fn scripts(self) -> Parsed<Self> {
        if !matches!(self.dword(0)?, 0x0001_0000 | 0x0001_0001) {
            return Err(E_FAIL);
        }
        self.offset(4)
    }

    fn language(self, script: u32, language: u32) -> Parsed<Option<Self>> {
        let Some(script) = self.scripts()?.tagged(0, script)? else {
            return Ok(None);
        };
        if language == 0 || language == DEFAULT_LANGUAGE {
            if script.word(0)? == 0 {
                return Ok(None);
            }
            return script.offset(0).map(Some);
        }
        script.tagged(2, language)
    }

    fn features(self, script: u32, language: u32) -> Parsed<Vec<(u32, Self)>> {
        let Some(lang) = self.language(script, language)? else {
            return Ok(Vec::new());
        };
        let list = self.offset(6)?;
        let count = list.count(0, 6)?;
        let required = lang.word(2)?;
        let mut indices = Vec::new();
        if required != u16::MAX {
            indices.push(required);
        }
        let mut seen = HashSet::new();
        if required != u16::MAX {
            seen.insert(required);
        }
        for i in 0..lang.count(4, 2)? {
            let index = lang.word(6 + i * 2)?;
            if seen.insert(index) {
                indices.push(index);
            }
        }
        let mut features = Vec::with_capacity(indices.len());
        for index in indices {
            if index as usize >= count {
                return Err(E_FAIL);
            }
            let at = 2 + index as usize * 6;
            features.push((list.tag(at)?, list.offset(at + 4)?));
        }
        Ok(features)
    }

    // Coverage indices select a corresponding Substitute, AlternateSet
    // or ValueRecord. Format 2 uses a start index for each inclusive range.
    fn coverage(self, glyph: u16) -> Parsed<Option<usize>> {
        let stride = match self.word(0)? {
            1 => 2,
            2 => 6,
            _ => return Err(E_FAIL),
        };
        let mut lo = 0;
        let mut hi = self.count(2, stride)?;
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            let at = 4 + mid * stride;
            let first = self.word(at)?;
            let last = if stride == 6 {
                self.word(at + 2)?
            } else {
                first
            };
            if last < first {
                return Err(E_FAIL);
            }
            if glyph < first {
                hi = mid;
            } else if glyph > last {
                lo = mid + 1;
            } else if stride == 2 {
                return Ok(Some(mid));
            } else {
                let delta = glyph - first;
                return Ok(Some(
                    self.word(at + 4)?.checked_add(delta).ok_or(E_FAIL)? as usize
                ));
            }
        }
        Ok(None)
    }

    fn class(self, glyph: u16) -> Parsed<usize> {
        match self.word(0)? {
            1 => {
                let start = self.word(2)?;
                let count = self.count(4, 2)?;
                if glyph < start || (glyph - start) as usize >= count {
                    return Ok(0);
                }
                Ok(self.word(6 + (glyph - start) as usize * 2)? as usize)
            }
            2 => {
                let mut lo = 0;
                let mut hi = self.count(2, 6)?;
                while lo < hi {
                    let mid = (lo + hi) / 2;
                    let at = 4 + mid * 6;
                    let start = self.word(at)?;
                    let end = self.word(at + 2)?;
                    if start > end {
                        return Err(E_FAIL);
                    }
                    if glyph < start {
                        hi = mid;
                    } else if glyph > end {
                        lo = mid + 1;
                    } else {
                        return Ok(self.word(at + 4)? as usize);
                    }
                }
                Ok(0)
            }
            _ => Err(E_FAIL),
        }
    }

    fn device(self, ppem: i32) -> Parsed<i32> {
        let start = self.word(0)? as i32;
        let end = self.word(2)? as i32;
        let format = self.word(4)?;
        if format == 0x8000 {
            log::warn!("usp10: GPOS VariationIndex requires a font variation store");
            return Err(E_NOTIMPL);
        }
        if start > end || !(1..=3).contains(&format) {
            return Err(E_FAIL);
        }
        if !(start..=end).contains(&ppem) {
            return Ok(0);
        }
        let width = 1usize << format;
        let bit = (ppem - start) as usize * width;
        let packed = self.word(6 + bit / 16 * 2)?;
        // Big-endian signed fields, most significant slot first.
        Ok((((packed << (bit % 16)) as i16) >> (16 - width)) as i32)
    }

    // Device offsets are relative to the immediate parent: PairSet for
    // explicit pairs, or the subtable itself for class pairs/single glyphs.
    fn value(self, format: u16, mut at: usize, scale: Scale) -> Parsed<[i32; 3]> {
        Scale::stride(format)?;
        let mut result = [0i32; 3];
        for bit in 0..8 {
            if format & (1 << bit) == 0 {
                continue;
            }
            let raw = self.word(at)?;
            at += 2;
            if raw == 0 {
                continue;
            }
            let value = if bit < 4 {
                (raw as i16 as f64 * scale.ppem as f64 / scale.em as f64).round() as i32
            } else {
                self.child(raw as usize)?.device(scale.ppem)?
            };
            let field = bit % 4;
            if field == 3 {
                if bit == 3 || value != 0 {
                    log::warn!("usp10: horizontal placement cannot encode a vertical GPOS advance");
                    return Err(E_NOTIMPL);
                }
            } else {
                result[field] = result[field].saturating_add(value);
            }
        }
        Ok(result)
    }

    fn single_pos(self, index: usize, scale: Scale) -> Parsed<[i32; 3]> {
        let format = self.word(4)?;
        let stride = Scale::stride(format)?;
        let at = match self.word(0)? {
            1 => 6,
            2 if index < self.count(6, stride)? => 8 + index * stride,
            _ => return Err(E_FAIL),
        };
        self.value(format, at, scale)
    }

    fn pair_pos(self, index: usize, first: u16, second: u16, scale: Scale) -> Parsed<Option<Pair>> {
        let f1 = self.word(4)?;
        let f2 = self.word(6)?;
        let size1 = Scale::stride(f1)?;
        let stride = size1 + Scale::stride(f2)?;
        let (parent, at) = match self.word(0)? {
            1 => {
                let set = self.child(self.element(8, index)? as usize)?;
                let record = stride + 2;
                let count = set.count(0, record)?;
                let mut lo = 0;
                let mut hi = count;
                while lo < hi {
                    let mid = (lo + hi) / 2;
                    if set.word(2 + mid * record)? < second {
                        lo = mid + 1;
                    } else {
                        hi = mid;
                    }
                }
                if lo == count || set.word(2 + lo * record)? != second {
                    return Ok(None);
                }
                (set, 4 + lo * record)
            }
            2 => {
                let row = self.offset(8)?.class(first)?;
                let col = self.offset(10)?.class(second)?;
                let rows = self.word(12)? as usize;
                let cols = self.word(14)? as usize;
                if row >= rows || col >= cols || self.0.len() < 16 + rows * cols * stride {
                    return Err(E_FAIL);
                }
                (self, 16 + (row * cols + col) * stride)
            }
            _ => return Err(E_FAIL),
        };
        Ok(Some(Pair {
            first: parent.value(f1, at, scale)?,
            second: parent.value(f2, at + size1, scale)?,
            // If the second glyph has no record it is the first glyph of
            // the next pair, e.g. a kern lookup over "AVA".
            consume: if f2 == 0 { 1 } else { 2 },
        }))
    }

    // MultipleSubstFormat1. A Sequence table can be shared by many
    // covered inputs. Return the checked view and consume its work
    // budget before materializing any glyphs from it.
    fn multiple(self, glyph: u16, choice: usize) -> Parsed<Option<(Self, usize)>> {
        if self.word(0)? != 1 {
            return Err(E_FAIL);
        }
        let Some(index) = self.offset(2)?.coverage(glyph)? else {
            return Ok(None);
        };
        if choice != 1 {
            return Err(E_INVALIDARG);
        }
        let sequence = self.child(self.element(4, index)? as usize)?;
        let n = sequence.count(0, 2)?;
        if n == 0 {
            return Err(E_FAIL); // OpenType prohibits deletion here.
        }
        Ok(Some((sequence, n)))
    }

    fn substitution_at(
        self,
        kind: u16,
        remaining: &[Item],
        choice: usize,
        max_ligature: usize,
        budget: &mut usize,
    ) -> Parsed<Option<(u16, usize)>> {
        let glyph = remaining[0].glyph;
        if !matches!(kind, 1 | 3 | 4) {
            log::warn!("usp10: unsupported GSUB lookup {kind} in a feature range");
            return Err(E_NOTIMPL);
        }
        let Some(index) = self.offset(2)?.coverage(glyph)? else {
            return Ok(None);
        };
        if kind != 3 && choice != 1 {
            return Err(E_INVALIDARG);
        }
        match (kind, self.word(0)?) {
            (1, 1) => Ok(Some((glyph.wrapping_add(self.word(4)?), 1))),
            (1, 2) => Ok(Some((self.element(4, index)?, 1))),
            (3, 1) => {
                let set = self.child(self.element(4, index)? as usize)?;
                if choice == 0 || choice > set.count(0, 2)? {
                    return Err(E_INVALIDARG);
                }
                Ok(Some((set.word(choice * 2)?, 1)))
            }
            (4, 1) => {
                let set = self.child(self.element(4, index)? as usize)?;
                for i in 0..set.count(0, 2)? {
                    *budget = budget.checked_sub(1).ok_or(E_FAIL)?;
                    let lig = set.offset(2 + i * 2)?;
                    let len = lig.word(2)? as usize;
                    if len < 2 {
                        return Err(E_FAIL);
                    }
                    if len > remaining.len() || len > max_ligature {
                        continue;
                    }
                    let mut matched = true;
                    for (j, item) in remaining[1..len].iter().enumerate() {
                        *budget = budget.checked_sub(1).ok_or(E_FAIL)?;
                        if lig.word(4 + j * 2)? != item.glyph {
                            matched = false;
                            break;
                        }
                    }
                    if matched
                        && (max_ligature == usize::MAX
                            || remaining[..len]
                                .iter()
                                .map(|item| item.original_count)
                                .sum::<usize>()
                                <= max_ligature)
                    {
                        return Ok(Some((lig.word(0)?, len)));
                    }
                }
                Ok(None)
            }
            _ => Err(E_FAIL),
        }
    }

    fn anchor(self, scale: Scale) -> Parsed<Anchor> {
        let mut anchor = Anchor {
            design: [
                i32::from(self.word(2)? as i16),
                i32::from(self.word(4)? as i16),
            ],
            adjustment: [0; 2],
        };
        match self.word(0)? {
            1 => {}
            2 => {
                // The Apple backend does not grid-fit TrueType outline
                // points. OpenType specifies the design anchor as the
                // fallback when the contour point cannot be grid-fitted.
                self.word(6)?;
            }
            3 => {
                for axis in 0..2 {
                    let offset = self.word(6 + axis * 2)?;
                    if offset != 0 {
                        anchor.adjustment[axis] =
                            self.child(offset as usize)?.device(scale.ppem)?;
                    }
                }
            }
            _ => return Err(E_FAIL),
        }
        Ok(anchor)
    }

    // MarkBasePosFormat1 and MarkMarkPosFormat1 have the same record
    // layout. Their difference is how the caller finds the parent glyph.
    fn mark_delta(
        self,
        kind: u16,
        mark: u16,
        parent: u16,
        scale: Scale,
        component: Option<(usize, usize)>,
    ) -> Parsed<Option<[i32; 2]>> {
        if self.word(0)? != 1 {
            return Err(E_FAIL);
        }
        let Some(mark_index) = self.offset(2)?.coverage(mark)? else {
            return Ok(None);
        };
        let Some(parent_index) = self.offset(4)?.coverage(parent)? else {
            return Ok(None);
        };
        let classes = self.word(6)? as usize;
        let marks = self.offset(8)?;
        let bases = self.offset(10)?;
        if classes == 0 || mark_index >= marks.count(0, 4)? {
            return Err(E_FAIL);
        }
        let (bases, parent_index) = if kind == 5 {
            let ligature = bases.child(bases.element(0, parent_index)? as usize)?;
            let count = ligature.count(0, classes * 2)?;
            let index = match (count, component) {
                (0, _) => return Err(E_FAIL),
                (1, _) => 0,
                (_, Some((index, total))) if total == count && index < count => index,
                _ => {
                    log::warn!("usp10: mark has no unambiguous component in {count}-part ligature");
                    return Err(E_NOTIMPL);
                }
            };
            (ligature, index)
        } else {
            if parent_index >= bases.count(0, classes * 2)? {
                return Err(E_FAIL);
            }
            (bases, parent_index)
        };
        let category = marks.word(2 + 4 * mark_index)? as usize;
        if category >= classes {
            return Err(E_FAIL);
        }
        let base_offset = bases.word(2 + (parent_index * classes + category) * 2)?;
        if base_offset == 0 {
            return Ok(None); // A base need not accept every mark class.
        }
        let point = marks.offset(4 + 4 * mark_index)?.anchor(scale)?;
        let to = bases.child(base_offset as usize)?.anchor(scale)?;
        Ok(Some(std::array::from_fn(|axis| {
            let delta = to.design[axis] - point.design[axis];
            let pixels = f64::from(delta) * f64::from(scale.ppem) / f64::from(scale.em);
            (pixels.round() as i32)
                .saturating_add(to.adjustment[axis])
                .saturating_sub(point.adjustment[axis])
        })))
    }

    fn positioning_at(
        self,
        kind: u16,
        glyph: u16,
        next: Option<u16>,
        scale: Scale,
    ) -> Parsed<Option<Pair>> {
        if !matches!(kind, 1 | 2) {
            log::warn!("usp10: unsupported GPOS lookup {kind} in a feature range");
            return Err(E_NOTIMPL);
        }
        let Some(index) = self.offset(2)?.coverage(glyph)? else {
            return Ok(None);
        };
        match (kind, next) {
            (1, _) => Ok(Some(Pair {
                first: self.single_pos(index, scale)?,
                second: [0; 3],
                consume: 1,
            })),
            (2, Some(second)) => self.pair_pos(index, glyph, second, scale),
            _ => Ok(None),
        }
    }

    // Collect the feature's lookup indices in order. Ignore repeated
    // references to the same lookup and never follow nested extensions.
    fn lookups(
        self,
        script: u32,
        language: u32,
        feature: u32,
        extension: u16,
        mut visit: impl FnMut(LookupFlags, u16, Self) -> Parsed<bool>,
    ) -> Parsed<()> {
        self.lookup_groups(script, language, feature, extension, |flags, subtables| {
            for &(kind, sub) in subtables {
                // Only the first covering subtable in a lookup applies.
                if visit(flags, kind, sub)? {
                    break;
                }
            }
            Ok(())
        })
    }

    fn lookup_groups(
        self,
        script: u32,
        language: u32,
        feature: u32,
        extension: u16,
        mut visit: impl FnMut(LookupFlags, &[(u16, Self)]) -> Parsed<()>,
    ) -> Parsed<()> {
        let list = self.offset(8)?;
        // Bad tables can point many feature or lookup indices at the
        // same long array. Keep the total amount of work proportional
        // to the actual byte length, including repeated offsets.
        let mut remaining = self.0.len().saturating_mul(4);
        let mut seen = HashSet::new();
        for (tag, feature_table) in self.features(script, language)? {
            if tag != feature {
                continue;
            }
            let count = feature_table.count(2, 2)?;
            remaining = remaining.checked_sub(count).ok_or(E_FAIL)?;
            for i in 0..count {
                let id = feature_table.word(4 + i * 2)? as usize;
                if !seen.insert(id) {
                    continue;
                }
                let lookup = list.child(list.element(0, id)? as usize)?;
                let kind = lookup.word(0)?;
                let sub_count = lookup.count(4, 2)?;
                remaining = remaining.checked_sub(sub_count).ok_or(E_FAIL)?;
                let mut subtables = Vec::with_capacity(sub_count);
                for j in 0..sub_count {
                    let mut sub = lookup.offset(6 + j * 2)?;
                    let mut ty = kind;
                    if ty == extension {
                        if sub.word(0)? != 1 {
                            return Err(E_FAIL);
                        }
                        ty = sub.word(2)?;
                        if ty == extension {
                            return Err(E_FAIL);
                        }
                        sub = sub.child(sub.dword(4)? as usize)?;
                    }
                    subtables.push((ty, sub));
                }
                let flags = lookup.word(2)?;
                let mark_set = if flags & 0x10 != 0 {
                    Some(lookup.word(6 + sub_count * 2)? as usize)
                } else {
                    None
                };
                visit(LookupFlags { flags, mark_set }, &subtables)?;
            }
        }
        Ok(())
    }
}

#[derive(Clone, Copy)]
struct Scale {
    ppem: i32,
    em: u16,
}
impl Scale {
    fn stride(format: u16) -> Parsed<usize> {
        if format & !0xff != 0 {
            return Err(E_FAIL);
        }
        Ok(format.count_ones() as usize * 2)
    }
}

pub(super) struct PlacementInfo<'a> {
    pub(super) widths: &'a [super::ABC],
    pub(super) chars: &'a [u16],
    pub(super) reverse: bool,
}

// A MarkLigPos component index is not in the font alone. Reconstruct the
// association for the simple ligatures produced by substitute_ranges using
// the original text, the retained marks and the post-substitution clusters.
fn mark_components(
    chars: &[u16],
    clusters: &[u16],
    vis: &[SCRIPT_VISATTR],
    rtl: bool,
) -> Parsed<Vec<Option<(usize, usize)>>> {
    if chars.len() != clusters.len() {
        return Err(E_INVALIDARG);
    }
    let mut result = vec![None; vis.len()];
    let mut start = 0;
    while start < chars.len() {
        let mut end = start + 1;
        while end < chars.len() && clusters[start] == clusters[end] {
            end += 1;
        }
        if end - start > 1 {
            let first = clusters[start] as usize;
            let last = if rtl {
                if start == 0 {
                    vis.len()
                } else {
                    clusters[start - 1] as usize
                }
            } else if end == chars.len() {
                vis.len()
            } else {
                clusters[end] as usize
            };
            if first >= last || last > vis.len() {
                return Err(E_INVALIDARG);
            }
            let mut marks = Vec::new();
            let mut bases = 0usize;
            for ch in char::decode_utf16(chars[start..end].iter().copied()) {
                let scalar = ch.map_or(0xfffd, u32::from);
                if super::is_combining_mark(scalar) {
                    marks.push(bases.checked_sub(1));
                } else if scalar > 0xffff || !super::is_zero_width_char(scalar as u16) {
                    bases += 1;
                }
            }
            if !marks.is_empty() {
                let mut indices = (first..last)
                    .filter(|&i| vis[i].f_diacritic())
                    .collect::<Vec<_>>();
                if rtl {
                    indices.reverse();
                }
                if marks.len() == indices.len() {
                    for (index, component) in indices.into_iter().zip(marks) {
                        result[index] = component.map(|part| (part, bases));
                    }
                }
            }
        }
        start = end;
    }
    Ok(result)
}

struct Anchor {
    design: [i32; 2],
    adjustment: [i32; 2],
}

struct Pair {
    first: [i32; 3],
    second: [i32; 3],
    consume: usize,
}

fn add_value(dst: &mut [i32; 3], value: [i32; 3]) {
    for (d, v) in dst.iter_mut().zip(value) {
        *d = d.saturating_add(v);
    }
}

// TEXTRANGE_PROPERTIES is a feature pointer followed by a signed count
// on Win64. Read its fields separately to permit unaligned guest records.
struct FeatureRange {
    end: usize,
    records: std::sync::Arc<[(u32, usize)]>,
}

pub(super) struct Features {
    script: u32,
    language: u32,
    ranges: Vec<FeatureRange>,
    max_ligature: usize,
}

impl Features {
    pub(super) unsafe fn read(
        script: u32,
        language: u32,
        lengths: *const i32,
        properties: *const *const std::ffi::c_void,
        count: i32,
        chars: usize,
    ) -> Parsed<Self> {
        use std::collections::HashMap;
        use std::sync::Arc;
        if count < 0
            || count as usize > chars
            || !gdi32::guest_buffer(lengths, count as usize, false)
            || !gdi32::guest_buffer(properties, count as usize, false)
        {
            return Err(E_INVALIDARG);
        }
        let mut ranges = Vec::with_capacity(count as usize);
        let mut shared: HashMap<usize, Arc<[(u32, usize)]>> = HashMap::new();
        let mut end = 0usize;
        // Shared property arrays are common for nested formatting spans.
        // Bound decoded feature storage separately from the glyph buffers.
        let mut available = 1usize << 20;
        for i in 0..count as usize {
            let length = lengths.add(i).read_unaligned();
            if length <= 0 || length as usize > chars - end {
                return Err(E_INVALIDARG);
            }
            end += length as usize;
            let p = properties.add(i).read_unaligned().cast::<u8>();
            let records: Arc<[(u32, usize)]> = if p.is_null() {
                Arc::from([])
            } else if let Some(existing) = shared.get(&(p as usize)) {
                existing.clone()
            } else {
                if !gdi32::guest_buffer(p, 12, false) {
                    return Err(E_INVALIDARG);
                }
                let start = p.cast::<*const [u32; 2]>().read_unaligned();
                let n = p.add(8).cast::<i32>().read_unaligned();
                if n < 0 || n > u16::MAX as i32 || !gdi32::guest_buffer(start, n as usize, false) {
                    return Err(E_INVALIDARG);
                }
                available = available.checked_sub(n as usize).ok_or(E_OUTOFMEMORY)?;
                let mut entries = Vec::new();
                let mut seen = HashSet::new();
                for j in (0..n as usize).rev() {
                    let [tag, value] = start.add(j).read_unaligned();
                    if value > i32::MAX as u32 {
                        return Err(E_INVALIDARG);
                    }
                    // A zero parameter disables this feature. Parameters
                    // above one choose a one-based alternate glyph.
                    if seen.insert(tag) && value != 0 {
                        entries.push((tag, value as usize));
                    }
                }
                entries.reverse();
                let records: Arc<[(u32, usize)]> = Arc::from(entries);
                shared.insert(p as usize, records.clone());
                records
            };
            ranges.push(FeatureRange { end, records });
        }
        if count > 0 && end != chars {
            return Err(E_INVALIDARG);
        }
        Ok(Self {
            script,
            language,
            ranges,
            max_ligature: usize::MAX,
        })
    }

    pub(super) fn for_gdi(script: u32, feature: u32, chars: usize, limit: u16) -> Self {
        Self {
            script,
            language: DEFAULT_LANGUAGE,
            ranges: vec![FeatureRange {
                end: chars,
                records: std::sync::Arc::from([(feature, 1)]),
            }],
            max_ligature: if limit == 0 {
                usize::MAX
            } else {
                limit as usize
            },
        }
    }

    pub(super) fn active(&self) -> bool {
        self.ranges.iter().any(|range| !range.records.is_empty())
    }

    // Ranges are in character order. Apply features in logical glyph
    // order, assigning a cluster crossing a boundary to its first range.
    fn spans(
        &self,
        clusters: &[u16],
        glyphs: usize,
        rtl: bool,
    ) -> Parsed<Vec<std::ops::Range<usize>>> {
        if self.ranges.last().map(|r| r.end) != Some(clusters.len()) {
            return Err(E_INVALIDARG);
        }
        let mut prev = 0;
        for &c in clusters {
            if c as usize >= glyphs {
                return Err(E_INVALIDARG);
            }
            let index = if rtl {
                glyphs - 1 - c as usize
            } else {
                c as usize
            };
            if index < prev {
                log::warn!("usp10: feature ranges require ordered logical clusters");
                return Err(E_NOTIMPL);
            }
            prev = index;
        }
        let mut spans = Vec::with_capacity(self.ranges.len());
        let mut start = 0;
        let mut next = 0;
        for range in &self.ranges {
            next = next.max(range.end);
            while next < clusters.len() && clusters[next] == clusters[next - 1] {
                next += 1;
            }
            let end = if next == clusters.len() {
                glyphs
            } else if rtl {
                // RTL clusters point at their lowest visual glyph index.
                // A boundary is after the last cluster already consumed,
                // even when the next cluster contains multiple marks.
                glyphs - clusters[next - 1] as usize
            } else {
                clusters[next] as usize
            };
            spans.push(start..end);
            start = end;
        }
        Ok(spans)
    }

    fn tags(&self, table: Table<'_>) -> Parsed<(u32, u32)> {
        let script = if table.scripts()?.tagged(0, self.script)?.is_some() {
            self.script
        } else {
            ot_tag(b"DFLT")
        };
        let language = if table.language(script, self.language)?.is_some() {
            self.language
        } else {
            DEFAULT_LANGUAGE
        };
        Ok((script, language))
    }
}

#[derive(Clone, Copy)]
struct Item {
    glyph: u16,
    vis: SCRIPT_VISATTR,
    // Number of glyphs before substitution. Multiple successive ligatures
    // can fold items that themselves already represent ligatures.
    // Extra outputs of a multiple substitution belong to the first
    // output's cluster, so only that output accounts for the input.
    original_count: usize,
}

#[derive(Clone, Copy)]
struct LookupFlags {
    flags: u16,
    mark_set: Option<usize>,
}

// OpenType Layout Common Table Formats, LookupFlag. GDEF glyph classes
// describe the current glyphs, including the products of prior GSUB
// lookups. A mark set supersedes an attachment type. IGNORE_MARKS in
// turn supersedes both, regardless of the particular mark encountered.
struct GlyphFilter<'a> {
    flags: u16,
    classes: Option<Table<'a>>,
    attachment: Option<Table<'a>>,
    coverage: Option<Table<'a>>,
}

impl LookupFlags {
    fn filter(self, gdef: &[u8]) -> Parsed<GlyphFilter<'_>> {
        let flags = self.flags;
        let mut filter = GlyphFilter {
            flags,
            classes: None,
            attachment: None,
            coverage: None,
        };
        if flags & 0xe0 != 0 {
            return Err(E_FAIL); // Reserved bits must be zero.
        }
        if flags & !1 == 0 {
            return Ok(filter); // RIGHT_TO_LEFT only affects cursive attachment.
        }
        let table = Table(gdef);
        let version = table.dword(0)?;
        if !matches!(version, 0x0001_0000 | 0x0001_0002 | 0x0001_0003) {
            return Err(E_FAIL);
        }
        filter.classes = Some(table.offset(4)?);
        if flags & 8 == 0 {
            if let Some(set) = self.mark_set {
                if version < 0x0001_0002 {
                    return Err(E_FAIL);
                }
                let sets = table.offset(12)?;
                if sets.word(0)? != 1 || set >= sets.count(2, 4)? {
                    return Err(E_FAIL);
                }
                filter.coverage = Some(sets.child(sets.dword(4 + set * 4)? as usize)?);
            } else if flags >> 8 != 0 {
                filter.attachment = Some(table.offset(10)?);
            }
        }
        Ok(filter)
    }
}

impl GlyphFilter<'_> {
    fn skip(&self, glyph: u16) -> Parsed<bool> {
        let Some(classes) = self.classes else {
            return Ok(false);
        };
        match classes.class(glyph)? {
            0 | 4 => Ok(false), // unclassified or component
            1 => Ok(self.flags & 2 != 0),
            2 => Ok(self.flags & 4 != 0),
            3 if self.flags & 8 != 0 => Ok(true),
            3 => {
                if let Some(coverage) = self.coverage {
                    return Ok(coverage.coverage(glyph)?.is_none());
                }
                if let Some(attachment) = self.attachment {
                    return Ok(attachment.class(glyph)? != usize::from(self.flags >> 8));
                }
                Ok(false)
            }
            _ => Err(E_FAIL),
        }
    }
}

#[derive(Clone, Copy)]
pub(super) enum Query {
    Scripts,
    Languages(u32),
    Features(u32, u32),
}

pub(super) struct Layout {
    gsub: Vec<u8>,
    gpos: Vec<u8>,
    gdef: Vec<u8>,
    glyph_count: u16,
    units_per_em: u16,
}

unsafe fn read_table(hdc: usize, name: &[u8; 4]) -> Parsed<Vec<u8>> {
    let tag = ot_tag(name);
    let bytes = gdi32::GetFontData(hdc, tag, 0, std::ptr::null_mut(), 0);
    if bytes == u32::MAX || bytes == 0 {
        return Ok(Vec::new());
    }
    let mut data = Vec::new();
    data.try_reserve_exact(bytes as usize)
        .map_err(|_| E_OUTOFMEMORY)?;
    data.resize(bytes as usize, 0);
    if gdi32::GetFontData(hdc, tag, 0, data.as_mut_ptr(), bytes) != bytes {
        return Err(E_FAIL);
    }
    Ok(data)
}

unsafe fn font_word(hdc: usize, name: &[u8; 4], offset: u32) -> Parsed<u16> {
    let mut bytes = [0; 2];
    if gdi32::GetFontData(hdc, ot_tag(name), offset, bytes.as_mut_ptr(), 2) != 2 {
        return Err(E_FAIL);
    }
    Ok(u16::from_be_bytes(bytes))
}

impl Layout {
    pub(super) unsafe fn load(hdc: usize) -> Parsed<Self> {
        let glyph_count = font_word(hdc, b"maxp", 4)?;
        let units_per_em = font_word(hdc, b"head", 18)?;
        if glyph_count == 0 || units_per_em == 0 {
            return Err(E_FAIL);
        }
        Ok(Self {
            gsub: read_table(hdc, b"GSUB")?,
            gpos: read_table(hdc, b"GPOS")?,
            gdef: read_table(hdc, b"GDEF")?,
            glyph_count,
            units_per_em,
        })
    }

    pub(super) fn tags(&self, query: Query, analysis: Option<SCRIPT_ANALYSIS>) -> Parsed<Vec<u32>> {
        let mut tags = Vec::new();
        let mut seen = HashSet::new();
        let mut script_present = false;
        let mut default_language = false;
        for bytes in [&self.gsub, &self.gpos] {
            if bytes.is_empty() {
                continue;
            }
            let table = Table(bytes);
            let scripts = table.scripts()?;
            match query {
                Query::Scripts => {
                    for i in scripts.records(0)? {
                        let tag = scripts.tag(2 + i * 6)?;
                        if seen.insert(tag) {
                            tags.push(tag);
                        }
                    }
                }
                Query::Languages(script) => {
                    let Some(system) = scripts.tagged(0, script)? else {
                        continue;
                    };
                    script_present = true;
                    default_language |= system.word(0)? != 0;
                    for i in system.records(2)? {
                        let tag = system.tag(4 + i * 6)?;
                        if seen.insert(tag) {
                            tags.push(tag);
                        }
                    }
                }
                Query::Features(script, language) => {
                    script_present |= scripts.tagged(0, script)?.is_some();
                    for (tag, _) in table.features(script, language)? {
                        if seen.insert(tag) {
                            tags.push(tag);
                        }
                    }
                }
            }
        }
        if default_language && seen.insert(DEFAULT_LANGUAGE) {
            tags.push(DEFAULT_LANGUAGE);
        }
        if let Some(sa) = analysis {
            if matches!(query, Query::Scripts) {
                if sa.script() != super::SCRIPT_UNDEFINED {
                    let requested = super::script_ot_tag(sa.script());
                    if !seen.contains(&requested) {
                        return Err(USP_E_SCRIPT_NOT_IN_FONT);
                    }
                    return Ok(vec![requested]);
                }
            } else if !script_present {
                return Err(E_INVALIDARG);
            }
        }
        Ok(tags)
    }

    pub(super) fn check_script(
        &self,
        script: u32,
        analysis: Option<SCRIPT_ANALYSIS>,
    ) -> Parsed<()> {
        if analysis.is_none() {
            return Ok(());
        }
        for bytes in [&self.gsub, &self.gpos] {
            if !bytes.is_empty() && Table(bytes).scripts()?.tagged(0, script)?.is_some() {
                return Ok(());
            }
        }
        Err(E_INVALIDARG)
    }

    pub(super) fn substitute_ranges(
        &self,
        features: &Features,
        glyphs: &mut Vec<u16>,
        clusters: &mut [u16],
        vis: &mut Vec<SCRIPT_VISATTR>,
        rtl: bool,
    ) -> Parsed<()> {
        if self.gsub.is_empty() || !features.active() {
            return Ok(());
        }
        if glyphs.len() != vis.len() || glyphs.iter().any(|&g| g >= self.glyph_count) {
            return Err(E_INVALIDARG);
        }
        let spans = features.spans(clusters, glyphs.len(), rtl)?;
        let mut items = glyphs
            .iter()
            .zip(vis.iter())
            .map(|(&glyph, &vis)| Item {
                glyph,
                vis,
                original_count: 1,
            })
            .collect::<Vec<_>>();
        if rtl {
            items.reverse();
        }
        let table = Table(&self.gsub);
        let (script, language) = features.tags(table)?;
        let mut budget = self
            .gsub
            .len()
            .saturating_mul(8)
            .saturating_add(glyphs.len() * 128);
        let mut result = Vec::with_capacity(items.len());
        for (span, range) in spans.into_iter().zip(&features.ranges) {
            if span.is_empty() {
                continue;
            }
            let mut run = items[span].to_vec();
            for &(tag, choice) in range.records.iter() {
                table.lookup_groups(script, language, tag, 7, |flags, subtables| {
                    let filter = flags.filter(&self.gdef)?;
                    budget = budget.checked_sub(run.len()).ok_or(E_FAIL)?;
                    let mut active = Vec::with_capacity(run.len());
                    let mut offsets = Vec::with_capacity(run.len());
                    for (i, &item) in run.iter().enumerate() {
                        if !filter.skip(item.glyph)? {
                            active.push(item);
                            offsets.push(i);
                        }
                    }
                    let mut output = Vec::with_capacity(run.len());
                    let mut cursor = 0;
                    let mut read = 0;
                    while read < active.len() {
                        let mut item = active[read];
                        let mut count = 1;
                        let mut expanded = None;
                        for &(kind, sub) in subtables {
                            budget = budget.checked_sub(1).ok_or(E_FAIL)?;
                            if kind == 2 {
                                if let Some((sequence, n)) = sub.multiple(item.glyph, choice)? {
                                    if output.len() + n > u16::MAX as usize {
                                        return Err(E_OUTOFMEMORY);
                                    }
                                    budget = budget.checked_sub(n).ok_or(E_FAIL)?;
                                    item.glyph = sequence.word(2)?;
                                    if item.glyph >= self.glyph_count {
                                        return Err(E_FAIL);
                                    }
                                    expanded = Some((sequence, n));
                                    break;
                                }
                                continue;
                            }
                            if let Some((replacement, consumed)) = sub.substitution_at(
                                kind,
                                &active[read..],
                                choice,
                                features.max_ligature,
                                &mut budget,
                            )? {
                                if replacement >= self.glyph_count {
                                    return Err(E_FAIL);
                                }
                                item.glyph = replacement;
                                count = consumed;
                                break;
                            }
                        }
                        let start = offsets[read];
                        let end = offsets[read + count - 1] + 1;
                        output.extend_from_slice(&run[cursor..start]);
                        item.original_count =
                            run[start..end].iter().map(|v| v.original_count).sum();
                        output.push(item);
                        if let Some((sequence, n)) = expanded {
                            let gdef = Table(&self.gdef);
                            let classes = if !self.gdef.is_empty() && gdef.word(4)? != 0 {
                                Some(gdef.offset(4)?)
                            } else {
                                None
                            };
                            for index in 1..n {
                                let glyph = sequence.word(2 + 2 * index)?;
                                if glyph >= self.glyph_count {
                                    return Err(E_FAIL);
                                }
                                let mark = classes.map(|c| c.class(glyph)).transpose()? == Some(3);
                                output.push(Item {
                                    glyph,
                                    vis: SCRIPT_VISATTR::new(0, false, mark, mark),
                                    original_count: 0,
                                });
                            }
                        }
                        // Marks skipped between ligature components remain
                        // in visual order and share the ligature cluster.
                        for pair in offsets[read..read + count].windows(2) {
                            for mut ignored in run[pair[0] + 1..pair[1]].iter().copied() {
                                ignored.original_count = 0;
                                ignored.vis.bits &= !(1 << 4);
                                output.push(ignored);
                            }
                        }
                        cursor = end;
                        read += count;
                    }
                    output.extend_from_slice(&run[cursor..]);
                    if output.len() > u16::MAX as usize {
                        return Err(E_OUTOFMEMORY);
                    }
                    run = output;
                    Ok(())
                })?;
            }
            if result.len() + run.len() > u16::MAX as usize {
                return Err(E_OUTOFMEMORY);
            }
            result.extend(run);
        }
        if rtl {
            result.reverse();
        }
        let mut remap = Vec::with_capacity(glyphs.len());
        glyphs.clear();
        vis.clear();
        let mut first_visual = 0;
        for item in result {
            if item.original_count != 0 {
                // Reversal puts extra outputs and marks retained inside a
                // ligature before the replacement, at its visual start.
                let target = if rtl { first_visual } else { glyphs.len() };
                remap.resize(remap.len() + item.original_count, target as u16);
                first_visual = glyphs.len() + 1;
            }
            glyphs.push(item.glyph);
            vis.push(item.vis);
        }
        for c in clusters {
            *c = remap[*c as usize];
        }
        Ok(())
    }

    pub(super) fn position_ranges(
        &self,
        features: &Features,
        glyphs: &[u16],
        clusters: &[u16],
        vis: &[SCRIPT_VISATTR],
        rtl: bool,
        ppem: i32,
    ) -> Parsed<Vec<[i32; 3]>> {
        self.position_run(features, glyphs, clusters, vis, rtl, ppem, None)
    }

    pub(super) fn position_run(
        &self,
        features: &Features,
        glyphs: &[u16],
        clusters: &[u16],
        vis: &[SCRIPT_VISATTR],
        rtl: bool,
        ppem: i32,
        metrics: Option<PlacementInfo<'_>>,
    ) -> Parsed<Vec<[i32; 3]>> {
        if glyphs.len() != vis.len() || glyphs.iter().any(|&g| g >= self.glyph_count) {
            return Err(E_INVALIDARG);
        }
        let spans = features.spans(clusters, glyphs.len(), rtl)?;
        let mut adjusted = vec![[0i32; 3]; glyphs.len()];
        if self.gpos.is_empty() || !features.active() {
            return Ok(adjusted);
        }
        let mut attached = vec![None; glyphs.len()];
        let mut components = None;
        let table = Table(&self.gpos);
        let (script, language) = features.tags(table)?;
        let mut budget = self
            .gpos
            .len()
            .saturating_mul(8)
            .saturating_add(glyphs.len() * 128);
        let physical = |i: usize| if rtl { glyphs.len() - 1 - i } else { i };
        let scale = Scale {
            ppem,
            em: self.units_per_em,
        };
        for (span, range) in spans.into_iter().zip(&features.ranges) {
            if span.is_empty() {
                continue;
            }
            for &(tag, _) in range.records.iter() {
                table.lookup_groups(script, language, tag, 9, |flags, subtables| {
                    let filter = flags.filter(&self.gdef)?;
                    budget = budget.checked_sub(span.len()).ok_or(E_FAIL)?;
                    let mut active = Vec::with_capacity(span.len());
                    for index in span.clone().map(physical) {
                        if !filter.skip(glyphs[index])? {
                            active.push(index);
                        }
                    }
                    let mut base = None;
                    let mark_lookup = subtables.iter().any(|(kind, _)| matches!(kind, 4..=6));
                    if components.is_none() && subtables.iter().any(|(kind, _)| *kind == 5) {
                        if let Some(info) = &metrics {
                            components = Some(mark_components(info.chars, clusters, vis, rtl)?);
                        }
                    }
                    let classes = if mark_lookup
                        && !self.gdef.is_empty()
                        && Table(&self.gdef).word(4)? != 0
                    {
                        Some(Table(&self.gdef).offset(4)?)
                    } else {
                        None
                    };
                    let mut read = 0;
                    while read < active.len() {
                        let i = active[read];
                        let next = active.get(read + 1).copied();
                        let mut count = 1;
                        for &(kind, sub) in subtables {
                            budget = budget.checked_sub(1).ok_or(E_FAIL)?;
                            if matches!(kind, 4..=6) {
                                let parent = if kind != 6 {
                                    base
                                } else {
                                    read.checked_sub(1).map(|p| active[p])
                                };
                                if let Some(j) = parent {
                                    if let Some([dx, dy]) = sub.mark_delta(
                                        kind,
                                        glyphs[i],
                                        glyphs[j],
                                        scale,
                                        components.as_ref().and_then(|v| v[i]),
                                    )? {
                                        adjusted[i][0] = dx;
                                        adjusted[i][1] = dy;
                                        attached[i] = Some(j);
                                        break;
                                    }
                                }
                                continue;
                            }
                            if let Some(pair) =
                                sub.positioning_at(kind, glyphs[i], next.map(|j| glyphs[j]), scale)?
                            {
                                add_value(&mut adjusted[i], pair.first);
                                if let Some(j) = next {
                                    add_value(&mut adjusted[j], pair.second);
                                }
                                count = pair.consume;
                                break;
                            }
                        }
                        if mark_lookup {
                            let mark = if let Some(classes) = classes {
                                classes.class(glyphs[i])? == 3
                            } else {
                                vis[i].f_diacritic()
                            };
                            if !mark {
                                base = Some(i);
                            }
                        }
                        read += count;
                    }
                    Ok(())
                })?;
            }
        }
        if attached.iter().any(Option::is_some) {
            let Some(PlacementInfo {
                widths, reverse, ..
            }) = metrics
            else {
                log::warn!("usp10: glyph attachment requires physical placement metrics");
                return Err(E_NOTIMPL);
            };
            if widths.len() != glyphs.len() {
                return Err(E_INVALIDARG);
            }
            // Compute origins after all advance adjustments. Parents always
            // precede children in logical order, so even a stack of combining
            // marks is resolved in one pass without recursive traversal.
            let mut origins = vec![0i64; glyphs.len()];
            let mut pen = 0i64;
            for index in 0..glyphs.len() {
                let i = if reverse {
                    glyphs.len() - 1 - index
                } else {
                    index
                };
                origins[i] = pen;
                let width = if vis[i].f_zero_width() {
                    0
                } else {
                    widths[i].advance()
                };
                pen += i64::from(width.saturating_add(adjusted[i][2]));
            }
            for i in (0..glyphs.len()).map(physical) {
                if let Some(parent) = attached[i] {
                    let delta = origins[parent] - origins[i] + i64::from(adjusted[i][0]);
                    let du = if reverse { -delta } else { delta };
                    adjusted[i][0] =
                        i32::try_from(du + i64::from(adjusted[parent][0])).map_err(|_| E_FAIL)?;
                    adjusted[i][1] = adjusted[i][1].saturating_add(adjusted[parent][1]);
                }
            }
        }
        Ok(adjusted)
    }

    pub(super) fn alternates(
        &self,
        script: u32,
        language: u32,
        feature: u32,
        glyph: u16,
    ) -> Parsed<Vec<u16>> {
        if glyph >= self.glyph_count {
            return Err(E_INVALIDARG);
        }
        // Uniscribe reserves element zero for the original glyph, even
        // when the requested feature has no substitutions for this glyph.
        let mut result = vec![glyph];
        if self.gsub.is_empty() {
            return Ok(result);
        }
        let mut remaining = self.gsub.len().saturating_mul(4);
        let mut seen = HashSet::from([glyph]);
        let mut append = |v: u16| -> Parsed<()> {
            if v >= self.glyph_count {
                return Err(E_FAIL);
            }
            if seen.insert(v) {
                result.push(v);
            }
            Ok(())
        };
        Table(&self.gsub).lookups(script, language, feature, 7, |flags, kind, sub| {
            if !matches!(kind, 1 | 3) || flags.filter(&self.gdef)?.skip(glyph)? {
                return Ok(false);
            }
            let Some(index) = sub.offset(2)?.coverage(glyph)? else {
                return Ok(false);
            };
            match (kind, sub.word(0)?) {
                (1, 1) => append(glyph.wrapping_add(sub.word(4)?))?,
                (1, 2) => append(sub.element(4, index)?)?,
                (3, 1) => {
                    let set = sub.child(sub.element(4, index)? as usize)?;
                    let count = set.count(0, 2)?;
                    remaining = remaining.checked_sub(count).ok_or(E_FAIL)?;
                    for i in 0..count {
                        append(set.word(2 + i * 2)?)?;
                    }
                }
                _ => return Err(E_FAIL),
            }
            Ok(true)
        })?;
        Ok(result)
    }

    pub(super) fn substitution(
        &self,
        script: u32,
        language: u32,
        feature: u32,
        glyph: u16,
        index: usize,
    ) -> Parsed<u16> {
        if glyph >= self.glyph_count {
            return Err(E_INVALIDARG);
        }
        if index == 0 {
            return Ok(glyph);
        }
        let list = self.alternates(script, language, feature, glyph)?;
        list.get(index).copied().ok_or(E_INVALIDARG)
    }

    pub(super) fn position(
        &self,
        script: u32,
        language: u32,
        feature: u32,
        glyph: u16,
        height: i32,
        enabled: bool,
    ) -> Parsed<[i32; 3]> {
        if glyph >= self.glyph_count {
            return Err(E_INVALIDARG);
        }
        let mut total = [0i32; 3];
        if !enabled || self.gpos.is_empty() {
            return Ok(total);
        }
        Table(&self.gpos).lookups(script, language, feature, 9, |flags, kind, sub| {
            if kind != 1 || flags.filter(&self.gdef)?.skip(glyph)? {
                return Ok(false);
            }
            let Some(index) = sub.offset(2)?.coverage(glyph)? else {
                return Ok(false);
            };
            add_value(
                &mut total,
                sub.single_pos(
                    index,
                    Scale {
                        ppem: height,
                        em: self.units_per_em,
                    },
                )?,
            );
            Ok(true)
        })?;
        Ok(total)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::usp10::{
        register_cache, script_caches, ScriptCacheData, ScriptFreeCache, ScriptGetFontFeatureTags,
        ScriptGetFontLanguageTags, ScriptGetFontScriptTags, ScriptPositionSingleGlyph,
        ScriptSubstituteSingleGlyph, E_PENDING, GOFFSET, SCRIPT_ARABIC, SCRIPT_LATIN,
    };
    use crate::types::S_OK;
    use std::ffi::c_void;
    use std::ptr::{null, null_mut};
    use std::sync::Arc;

    const LATIN: u32 = ot_tag(b"latn");
    const SALT: u32 = ot_tag(b"salt");
    const LFBD: u32 = ot_tag(b"lfbd");
    const ALTERNATES: &[u16] = &[1, 8, 1, 14, 1, 1, 5, 2, 8, 9];

    // Construct minimal tables independently of the host's installed
    // fonts. A single language, feature and lookup are linked by index.
    fn table(tag: u32, kind: u16, sub: &[u16]) -> Vec<u8> {
        let mut result = Vec::new();
        let mut words = |values: &[u16]| {
            result.extend(values.iter().flat_map(|w| w.to_be_bytes()));
        };
        let tag = tag.swap_bytes();
        words(&[1, 0, 10, 30, 44]);
        words(&[1, 0x6c61, 0x746e, 8, 4, 0, 0, u16::MAX, 1, 0]);
        words(&[1, (tag >> 16) as u16, tag as u16, 8, 0, 1, 0]);
        words(&[1, 4, kind, 0, 1, 8]);
        words(sub);
        result
    }

    fn sample() -> Layout {
        Layout {
            gsub: table(SALT, 3, ALTERNATES),
            gdef: Vec::new(),
            gpos: table(LFBD, 1, &[1, 12, 7, 100, (-50i16) as u16, 200, 1, 1, 5]),
            glyph_count: 32,
            units_per_em: 1000,
        }
    }

    fn requested(tag: u32, value: usize, n: usize) -> Features {
        Features {
            script: LATIN,
            language: DEFAULT_LANGUAGE,
            max_ligature: usize::MAX,
            ranges: vec![FeatureRange {
                end: n,
                records: std::sync::Arc::from([(tag, value)]),
            }],
        }
    }

    #[test]
    fn wine12_feature_ranges_decode_shared_and_unaligned_guest_records() {
        unsafe {
            let mut raw = [0xabu8; 48];
            let p = raw.as_mut_ptr().add(1);
            let record = p.cast::<[u32; 2]>();
            record.write_unaligned([SALT, 2]);
            let descriptor = p.add(8);
            descriptor.cast::<*const [u32; 2]>().write_unaligned(record);
            descriptor.add(8).cast::<i32>().write_unaligned(1);
            let properties = p.add(20).cast::<*const c_void>();
            properties.write_unaligned(descriptor.cast());
            properties.add(1).write_unaligned(descriptor.cast());
            let lengths = p.add(36).cast::<i32>();
            lengths.write_unaligned(2);
            lengths.add(1).write_unaligned(1);
            let read = || Features::read(LATIN, 0, lengths, properties, 2, 3);
            let features = read().unwrap();
            assert!(std::sync::Arc::ptr_eq(
                &features.ranges[0].records,
                &features.ranges[1].records
            ));
            let mut ids = vec![5, 6, 5];
            let mut clusters = [0, 1, 2];
            let mut vis = vec![SCRIPT_VISATTR::default(); 3];
            sample()
                .substitute_ranges(&features, &mut ids, &mut clusters, &mut vis, false)
                .unwrap();
            assert_eq!(ids, [9, 6, 9]);
            record.write_unaligned([SALT, 0]);
            assert!(!read().unwrap().active());
            record.write_unaligned([SALT, u32::MAX]);
            assert!(matches!(read(), Err(E_INVALIDARG)));
            record.write_unaligned([SALT, 1]);
            lengths.write_unaligned(1);
            assert!(matches!(read(), Err(E_INVALIDARG)));
            lengths.write_unaligned(3);
            assert!(matches!(read(), Err(E_INVALIDARG)));
            descriptor.add(8).cast::<i32>().write_unaligned(-1);
            assert!(matches!(read(), Err(E_INVALIDARG)));
            assert_eq!((raw[0], raw[45]), (0xab, 0xab));
        }
    }

    #[test]
    fn wine12_ligatures_follow_feature_ranges_and_remap_rtl_clusters() {
        let mut layout = sample();
        let liga = ot_tag(b"liga");
        // One coverage entry for 5. Prefer 5,5,6 -> 11 over 5,6 -> 10.
        let sub = [1, 8, 1, 14, 1, 1, 5, 2, 6, 14, 11, 3, 5, 6, 10, 2, 6];
        layout.gsub = table(liga, 4, &sub);
        let mut ids = vec![5, 5, 6, 5, 6];
        let mut clusters = [0, 1, 2, 3, 4];
        let mut vis = vec![SCRIPT_VISATTR::default(); 5];
        layout
            .substitute_ranges(
                &requested(liga, 1, 5),
                &mut ids,
                &mut clusters,
                &mut vis,
                false,
            )
            .unwrap();
        assert_eq!(ids, [11, 10]);
        assert_eq!(clusters, [0, 0, 0, 1, 1]);
        assert_eq!(vis.len(), 2);
        let mut features = requested(liga, 1, 2);
        features.ranges.push(FeatureRange {
            end: 5,
            records: std::sync::Arc::from([(liga, 1)]),
        });
        let mut ids = vec![6, 5, 6, 5, 5];
        let mut clusters = [4, 3, 2, 1, 0];
        let mut vis = vec![SCRIPT_VISATTR::default(); 5];
        layout
            .substitute_ranges(&features, &mut ids, &mut clusters, &mut vis, true)
            .unwrap();
        assert_eq!(ids, [10, 6, 5, 5]);
        assert_eq!(clusters, [3, 2, 1, 0, 0]);
        // A missing component cannot publish partial output.
        layout.gsub.truncate(layout.gsub.len() - 1);
        let mut ids = vec![5, 6];
        let mut clusters = [0, 1];
        let mut vis = vec![SCRIPT_VISATTR::default(); 2];
        assert_eq!(
            layout.substitute_ranges(
                &requested(liga, 1, 2),
                &mut ids,
                &mut clusters,
                &mut vis,
                false
            ),
            Err(E_FAIL)
        );
        assert_eq!(ids, [5, 6]);
        assert_eq!(clusters, [0, 1]);
        layout.gsub = table(liga, 6, &sub);
        assert_eq!(
            layout.substitute_ranges(
                &requested(liga, 1, 2),
                &mut ids,
                &mut clusters,
                &mut vis,
                false
            ),
            Err(E_NOTIMPL)
        );
    }

    fn gdef() -> Vec<u8> {
        [
            1u16, 2, 14, 0, 0, 30, 40, // Base 5/6, marks 7/8, ligature 9.
            1, 5, 5, 1, 1, 3, 3, 2, // Attachment classes for marks 7 and 8 are 2 and 1.
            1, 7, 2, 2, 1, // Set 0 covers mark 8 only. Offsets are 32-bit here.
            1, 1, 0, 8, 1, 1, 8,
        ]
        .into_iter()
        .flat_map(u16::to_be_bytes)
        .collect()
    }

    #[test]
    fn wine12_multiple_substitution_keeps_cluster_bounds_in_both_directions() {
        let mut layout = sample();
        layout.gsub = table(SALT, 2, &[1, 8, 1, 14, 1, 1, 5, 3, 6, 7, 8]);
        layout.gdef = gdef();
        let base = SCRIPT_VISATTR::new(0, true, false, false);
        let mark = SCRIPT_VISATTR::new(0, false, true, true);
        for rtl in [false, true] {
            let mut ids = if rtl { vec![9, 5] } else { vec![5, 9] };
            let mut clusters = if rtl { [1, 0] } else { [0, 1] };
            let mut vis = vec![base; 2];
            layout
                .substitute_ranges(
                    &requested(SALT, 1, 2),
                    &mut ids,
                    &mut clusters,
                    &mut vis,
                    rtl,
                )
                .unwrap();
            assert_eq!(ids, if rtl { [9, 8, 7, 6] } else { [6, 7, 8, 9] });
            assert_eq!(clusters, if rtl { [1, 0] } else { [0, 3] });
            assert_eq!(vis, [base, mark, mark, base]);
        }
    }

    #[test]
    fn wine12_multiple_substitution_rejects_deletion_overflow_and_invalid_ids_atomically() {
        let mut layout = sample();
        let base = SCRIPT_VISATTR::new(0, true, false, false);
        for (sequence, choice, n, hr) in [
            (&[0u16][..], 1, 2, E_FAIL),
            (&[2, 6], 1, 2, E_FAIL),
            (&[2, 6, 32], 1, 2, E_FAIL),
            (&[1, 32], 1, 2, E_FAIL),
            (&[2, 6, 7], 2, 2, E_INVALIDARG),
            (&[2, 6, 7], 1, 32768, E_OUTOFMEMORY),
        ] {
            let sub = [&[1, 8, 1, 14, 1, 1, 5][..], sequence].concat();
            layout.gsub = table(SALT, 2, &sub);
            let mut ids = vec![5; n];
            let mut clusters = (0..n as u16).collect::<Vec<_>>();
            let mut vis = vec![base; n];
            assert_eq!(
                layout.substitute_ranges(
                    &requested(SALT, choice, n),
                    &mut ids,
                    &mut clusters,
                    &mut vis,
                    false
                ),
                Err(hr)
            );
            assert_eq!(ids, vec![5; n]);
            assert!(clusters.iter().copied().eq(0..n as u16));
            assert_eq!(vis, vec![base; n]);
        }
    }

    #[test]
    fn wine12_lookup_filters_preserve_marks_between_ligature_components() {
        let mut layout = sample();
        let liga = ot_tag(b"liga");
        layout.gsub = table(liga, 4, &[1, 8, 1, 14, 1, 1, 5, 1, 4, 10, 2, 6]);
        layout.gsub[50..52].copy_from_slice(&8u16.to_be_bytes());
        layout.gdef = gdef();
        let base = SCRIPT_VISATTR::new(0, true, false, false);
        let mark = SCRIPT_VISATTR::new(0, false, true, true);
        for rtl in [false, true] {
            let mut ids = vec![5, 7, 6, 9];
            let mut clusters = [0, 0, 2, 3];
            let mut vis = vec![base, mark, base, base];
            if rtl {
                ids.reverse();
                vis.reverse();
                clusters = [2, 2, 1, 0];
            }
            layout
                .substitute_ranges(
                    &requested(liga, 1, 4),
                    &mut ids,
                    &mut clusters,
                    &mut vis,
                    rtl,
                )
                .unwrap();
            assert_eq!(ids, if rtl { [9, 7, 10] } else { [10, 7, 9] });
            assert_eq!(clusters, if rtl { [1, 1, 1, 0] } else { [0, 0, 0, 2] });
            assert_eq!(vis, [base, mark, base]);
        }
        let mut features = requested(liga, 1, 1);
        features.ranges.push(FeatureRange {
            end: 4,
            records: std::sync::Arc::from([]),
        });
        assert_eq!(
            features.spans(&[3, 1, 1, 0], 4, true).unwrap(),
            [0..1, 1..4]
        );
        // Single-glyph lookups apply the same base/ligature filters.
        layout.gsub = table(SALT, 3, ALTERNATES);
        layout.gsub[50..52].copy_from_slice(&2u16.to_be_bytes());
        assert_eq!(layout.alternates(LATIN, 0, SALT, 5).unwrap(), [5]);
        layout.gsub[50..52].copy_from_slice(&4u16.to_be_bytes());
        assert_eq!(layout.alternates(LATIN, 0, SALT, 5).unwrap(), [5, 8, 9]);
    }

    #[test]
    fn wine12_gdef_mark_set_precedence_and_skipped_gpos_pair() {
        let mut layout = sample();
        layout.gdef = gdef();
        layout.gpos = table(LFBD, 1, &[1, 8, 4, 100, 1, 2, 7, 8]);
        let advance = |layout: &Layout, glyph| {
            layout
                .position(LATIN, 0, LFBD, glyph, 20, true)
                .map(|v| v[2])
        };
        layout.gpos[50..52].copy_from_slice(&0x0200u16.to_be_bytes());
        assert_eq!((advance(&layout, 7), advance(&layout, 8)), (Ok(2), Ok(0)));
        layout.gpos[50..52].copy_from_slice(&0x0210u16.to_be_bytes());
        layout.gpos[54..56].copy_from_slice(&10u16.to_be_bytes());
        layout.gpos.splice(56..56, [0, 0]);
        assert_eq!((advance(&layout, 7), advance(&layout, 8)), (Ok(0), Ok(2)));
        layout.gpos[50..52].copy_from_slice(&0x0218u16.to_be_bytes());
        assert_eq!((advance(&layout, 7), advance(&layout, 8)), (Ok(0), Ok(0)));
        layout.gpos[50..52].copy_from_slice(&0x10u16.to_be_bytes());
        layout.gpos[57] = 1;
        assert_eq!(advance(&layout, 7), Err(E_FAIL));
        layout.gpos[57] = 0;
        layout.gdef.pop();
        assert_eq!(advance(&layout, 8), Err(E_FAIL));

        layout.gdef = gdef();
        layout.gpos = table(
            LFBD,
            2,
            &[1, 12, 4, 0, 1, 18, 1, 1, 5, 1, 6, (-100i16) as u16],
        );
        layout.gpos[50..52].copy_from_slice(&8u16.to_be_bytes());
        let vis = [SCRIPT_VISATTR::default(); 3];
        let pos = |layout: &Layout, clusters: &[u16]| {
            layout.position_ranges(
                &requested(LFBD, 1, 3),
                &[5, 7, 6],
                clusters,
                &vis,
                false,
                20,
            )
        };
        assert_eq!(
            pos(&layout, &[0, 0, 2]).unwrap(),
            [[0, 0, -2], [0; 3], [0; 3]]
        );
        assert_eq!(pos(&layout, &[0, 2, 1]), Err(E_NOTIMPL));
        layout.gpos[48..50].copy_from_slice(&8u16.to_be_bytes());
        assert_eq!(pos(&layout, &[0, 0, 2]), Err(E_NOTIMPL));
    }

    #[test]
    fn wine12_anchors_link_base_and_stacked_marks_in_visual_or_logical_order() {
        use super::super::ABC;
        let mut layout = sample();
        layout.gdef = gdef();
        let feature = ot_tag(b"mark");
        let attach = |kind, mark, base| {
            table(
                feature,
                kind,
                &[
                    1, 12, 18, 1, 24, 36, 1, 1, mark, 1, 1, base,
                    // Mark origin (100,200), parent anchor (400,700).
                    1, 0, 6, 1, 100, 200, 1, 4, 1, 400, 700,
                ],
            )
        };
        let first = attach(4, 7, 5);
        let second = attach(6, 8, 7);
        // Two ordered lookups in the same feature.
        layout.gpos = first[..44].to_vec();
        layout.gpos[8..10].copy_from_slice(&46u16.to_be_bytes());
        layout.gpos[40..42].copy_from_slice(&2u16.to_be_bytes());
        for word in [1, 2, 6, 6 + (first.len() as u16 - 48)] {
            layout.gpos.extend_from_slice(&word.to_be_bytes());
        }
        layout.gpos.extend_from_slice(&first[48..]);
        layout.gpos.extend_from_slice(&second[48..]);
        let base = SCRIPT_VISATTR::new(0, true, false, false);
        let mark = SCRIPT_VISATTR::new(0, false, true, true);
        let widths = [ABC {
            abc_b: 16,
            ..ABC::default()
        }; 3];
        let features = requested(feature, 1, 3);
        let chars = [65u16, 0x301, 0x302];
        let position = |rtl, reverse| {
            let mut glyphs = [5, 7, 8];
            let mut vis = [base, mark, mark];
            if rtl {
                glyphs.reverse();
                vis.reverse();
            }
            layout
                .position_run(
                    &features,
                    &glyphs,
                    &[0; 3],
                    &vis,
                    rtl,
                    20,
                    Some(PlacementInfo {
                        widths: &widths,
                        chars: &chars,
                        reverse,
                    }),
                )
                .unwrap()
        };
        // Deltas are 6x10 pixels at 20 ppem. LTR subtracts the 16-pixel
        // advance, visual RTL starts at the mark, and logical RTL carries
        // a reversed horizontal offset for ScriptTextOut.
        assert_eq!(position(false, false), [[0; 3], [-10, 10, 0], [-4, 20, 0]]);
        assert_eq!(position(true, false), [[12, 20, 0], [6, 10, 0], [0; 3]]);
        assert_eq!(position(false, true), [[0; 3], [-6, 10, 0], [-12, 20, 0]]);
        assert_eq!(
            layout.position_ranges(
                &features,
                &[5, 7, 8],
                &[0; 3],
                &[base, mark, mark],
                false,
                20
            ),
            Err(E_NOTIMPL)
        );

        let scale = Scale { ppem: 20, em: 1000 };
        // Format 3 has a two-pixel X device adjustment at 20 ppem.
        let data = [3u16, 100, 200, 10, 0, 20, 20, 3, 0x0200]
            .into_iter()
            .flat_map(u16::to_be_bytes)
            .collect::<Vec<_>>();
        let anchor = Table(&data).anchor(scale).unwrap();
        assert_eq!(anchor.adjustment, [2, 0]);
        assert!(Table(&data[..17]).anchor(scale).is_err());
    }

    #[test]
    fn wine12_ligature_marks_use_their_source_component() {
        use super::super::ABC;
        let mut layout = sample();
        layout.gdef = gdef();
        let feature = ot_tag(b"mark");
        layout.gpos = table(
            feature,
            5,
            &[
                1, 12, 18, 1, 24, 36, 1, 1, 7, 1, 1, 9, 1, 0, 6, 1, 100, 200,
                // One ligature, two components with different origins.
                1, 4, 2, 6, 12, 1, 400, 700, 1, 900, 800,
            ],
        );
        let base = SCRIPT_VISATTR::new(0, true, false, false);
        let mark = SCRIPT_VISATTR::new(0, false, true, true);
        let widths = [ABC {
            abc_b: 24,
            ..ABC::default()
        }; 2];
        let position = |chars: &[u16]| {
            layout.position_run(
                &requested(feature, 1, chars.len()),
                &[9, 7],
                &vec![0; chars.len()],
                &[base, mark],
                false,
                20,
                Some(PlacementInfo {
                    widths: &widths,
                    chars,
                    reverse: false,
                }),
            )
        };
        assert_eq!(position(&[102, 0x301, 105]).unwrap()[1], [-18, 10, 0]);
        assert_eq!(position(&[102, 105, 0x301]).unwrap()[1], [-8, 12, 0]);
        assert_eq!(position(&[0xfb01, 0x301]), Err(E_NOTIMPL));
    }

    #[test]
    fn wine12_gpos_pairs_use_class_or_glyph_records_and_device_offsets() {
        let mut layout = sample();
        let kern = ot_tag(b"kern");
        let features = requested(kern, 1, 3);
        let vis = [SCRIPT_VISATTR::default(); 3];
        let pos = |layout: &Layout| {
            layout.position_ranges(&features, &[5, 6, 5], &[0, 1, 2], &vis, false, 20)
        };
        // PairSet tables for 5+6 and 6+5. The second glyph is the start
        // of the next pair if valueFormat2 is zero.
        let sub = [
            1,
            14,
            4,
            0,
            2,
            22,
            28,
            1,
            2,
            5,
            6,
            1,
            6,
            (-100i16) as u16,
            1,
            5,
            50,
        ];
        layout.gpos = table(kern, 2, &sub);
        assert_eq!(pos(&layout), Ok(vec![[0, 0, -2], [0, 0, 1], [0, 0, 0]]));
        // ClassDef formats 1 and 2, rows [0,1], columns [0,1].
        // Only class pair 1+1 has a nonzero adjustment.
        let sub = [
            2,
            24,
            4,
            0,
            30,
            38,
            2,
            2,
            0,
            0,
            0,
            (-150i16) as u16,
            1,
            1,
            5,
            1,
            5,
            1,
            1,
            2,
            1,
            6,
            6,
            1,
        ];
        layout.gpos = table(kern, 2, &sub);
        assert_eq!(pos(&layout), Ok(vec![[0, 0, -3], [0, 0, 0], [0, 0, 0]]));
        layout.gpos.pop();
        assert_eq!(pos(&layout), Err(E_FAIL));
        // A device offset in a PairValueRecord starts at the PairSet.
        let sub = [
            1, 12, 0x40, 1, 1, 18, 1, 1, 5, 1, 6, 8, 50, 17, 20, 2, 0x123f,
        ];
        layout.gpos = table(kern, 2, &sub);
        assert_eq!(pos(&layout), Ok(vec![[0, 0, -1], [1, 0, 0], [0, 0, 0]]));
        let device = Table(&[0, 17, 0, 20, 0, 2, 0x12, 0x3f]);
        assert_eq!(
            (16..=21)
                .map(|n| device.device(n).unwrap())
                .collect::<Vec<_>>(),
            [0, 1, 2, 3, -1, 0]
        );
        assert_eq!(Table(&[0, 1, 0, 2, 0, 1, 0x90, 0]).device(1), Ok(-2));
        assert_eq!(Table(&[0, 1, 0, 2, 0, 3, 0x80, 0x7f]).device(2), Ok(127));
        assert_eq!(Table(&[0, 1, 0, 2, 0x80, 0]).device(1), Err(E_NOTIMPL));
    }

    #[test]
    fn wine12_tags_use_actual_script_languages_and_features_across_tables() {
        let layout = sample();
        assert_eq!(layout.tags(Query::Scripts, None), Ok(vec![LATIN]));
        assert_eq!(
            layout.tags(Query::Languages(LATIN), None),
            Ok(vec![DEFAULT_LANGUAGE])
        );
        assert_eq!(
            layout.tags(Query::Features(LATIN, DEFAULT_LANGUAGE), None),
            Ok(vec![SALT, LFBD])
        );
        assert_eq!(
            layout.tags(Query::Features(LATIN, ot_tag(b"TRK ")), None),
            Ok(vec![])
        );
        assert_eq!(
            layout.tags(Query::Languages(ot_tag(b"grek")), None),
            Ok(vec![])
        );
        let mut sa = SCRIPT_ANALYSIS::default();
        sa.set_script(SCRIPT_LATIN);
        assert_eq!(layout.tags(Query::Scripts, Some(sa)), Ok(vec![LATIN]));
        sa.set_script(SCRIPT_ARABIC);
        assert_eq!(
            layout.tags(Query::Scripts, Some(sa)),
            Err(USP_E_SCRIPT_NOT_IN_FONT)
        );
        assert_eq!(
            layout.tags(Query::Languages(ot_tag(b"arab")), Some(sa)),
            Err(E_INVALIDARG)
        );
    }

    #[test]
    fn wine12_alternates_read_single_range_and_extension_lookups() {
        let mut layout = sample();
        assert_eq!(
            layout.alternates(LATIN, DEFAULT_LANGUAGE, SALT, 5),
            Ok(vec![5, 8, 9])
        );
        assert_eq!(
            layout.alternates(LATIN, DEFAULT_LANGUAGE, SALT, 6),
            Ok(vec![6])
        );
        assert_eq!(
            layout.alternates(LATIN, DEFAULT_LANGUAGE, LFBD, 5),
            Ok(vec![5])
        );
        assert_eq!(
            layout.alternates(LATIN, DEFAULT_LANGUAGE, SALT, 32),
            Err(E_INVALIDARG)
        );
        // SingleSubst format 1, negative delta, range coverage.
        layout.gsub = table(SALT, 1, &[1, 6, u16::MAX, 2, 1, 4, 6, 0]);
        assert_eq!(layout.alternates(LATIN, 0, SALT, 5), Ok(vec![5, 4]));
        // ExtensionSubst -> SingleSubst format 2, second coverage index.
        layout.gsub = table(SALT, 7, &[1, 1, 0, 8, 2, 10, 2, 7, 10, 1, 2, 4, 5]);
        assert_eq!(layout.alternates(LATIN, 0, SALT, 5), Ok(vec![5, 10]));
        assert_eq!(layout.substitution(LATIN, 0, SALT, 5, 2), Err(E_INVALIDARG));
        let mut ext = vec![1, 3, 0, 8];
        ext.extend_from_slice(ALTERNATES);
        layout.gsub = table(SALT, 7, &ext);
        assert_eq!(layout.alternates(LATIN, 0, SALT, 5), Ok(vec![5, 8, 9]));
    }

    #[test]
    fn wine12_malformed_layout_offsets_and_glyph_indices_fail() {
        let mut layout = sample();
        for len in 1..layout.gsub.len() {
            let mut truncated = sample();
            truncated.gsub.truncate(len);
            assert_eq!(
                truncated.alternates(LATIN, 0, SALT, 5),
                Err(E_FAIL),
                "len {len}"
            );
        }
        for invalid in [&[1, 7, 0, 8][..], &[1, 3, u16::MAX, u16::MAX][..]] {
            layout.gsub = table(SALT, 7, invalid);
            assert_eq!(layout.alternates(LATIN, 0, SALT, 5), Err(E_FAIL));
        }
        layout.gsub = table(SALT, 3, &[1, 8, 1, 14, 1, 1, 5, 1, 32]);
        assert_eq!(layout.alternates(LATIN, 0, SALT, 5), Err(E_FAIL));
        layout.gpos = table(LFBD, 1, &[1, 8, 8, 1, 1, 1, 5]);
        assert_eq!(layout.position(LATIN, 0, LFBD, 5, 20, true), Err(E_NOTIMPL));
        // Extension positioning, format 2, range coverage.
        layout.gpos = table(LFBD, 9, &[1, 1, 0, 8, 2, 12, 4, 2, 50, 100, 2, 1, 4, 5, 0]);
        assert_eq!(layout.position(LATIN, 0, LFBD, 5, 20, true), Ok([0, 0, 2]));
        assert_eq!(layout.position(LATIN, 0, LFBD, 5, 20, false), Ok([0, 0, 0]));
    }

    #[test]
    fn wine12_registered_alternate_glyphs_use_cached_tables_and_unaligned_outputs() {
        unsafe {
            type Alternate = unsafe extern "win64" fn(
                usize,
                *mut *mut c_void,
                *const SCRIPT_ANALYSIS,
                u32,
                u32,
                u32,
                u16,
                i32,
                *mut u16,
                *mut i32,
            ) -> HRESULT;
            let gdi = crate::lookup("gdi32.dll", "ScriptGetFontAlternateGlyphs").unwrap();
            let usp = crate::lookup("usp10.dll", "ScriptGetFontAlternateGlyphs").unwrap();
            assert_eq!(gdi, usp);
            let alternate: Alternate = std::mem::transmute(gdi);
            let mut cache = ScriptCacheData::from_hdc(0);
            cache.height = 20;
            assert!(cache.layout.set(sample()).is_ok());
            let mut handle = register_cache(&mut script_caches().lock().unwrap(), &Arc::new(cache));
            let old = handle;
            let mut buf = [0xccu8; 8];
            let mut size = [0xccu8; 6];
            let out = buf.as_mut_ptr().add(1).cast::<u16>();
            let n = size.as_mut_ptr().add(1).cast::<i32>();
            assert_eq!(
                alternate(0, &mut handle, null(), LATIN, 0, SALT, 5, 1, out, n),
                E_OUTOFMEMORY
            );
            assert_eq!(n.read_unaligned(), 0);
            assert_eq!(buf, [0xcc, 5, 0, 0xcc, 0xcc, 0xcc, 0xcc, 0xcc]);
            assert_eq!(
                alternate(0, &mut handle, null(), LATIN, 0, SALT, 5, 3, out, n),
                S_OK
            );
            assert_eq!(n.read_unaligned(), 3);
            assert_eq!(buf, [0xcc, 5, 0, 8, 0, 9, 0, 0xcc]);
            assert_eq!((size[0], size[5]), (0xcc, 0xcc));
            assert_eq!(
                ScriptSubstituteSingleGlyph(0, &mut handle, null(), LATIN, 0, SALT, 2, 5, out),
                S_OK
            );
            assert_eq!(out.read_unaligned(), 9);
            assert_eq!(
                ScriptSubstituteSingleGlyph(0, &mut handle, null(), LATIN, 0, SALT, 3, 5, out),
                E_INVALIDARG
            );
            assert_eq!(out.read_unaligned(), 9);
            let mut offset = GOFFSET::default();
            let packed = (3u64 << 32) | ((-1i32) as u32 as u64);
            assert_eq!(
                ScriptPositionSingleGlyph(
                    0,
                    &mut handle,
                    null(),
                    LATIN,
                    0,
                    LFBD,
                    1,
                    5,
                    10,
                    packed,
                    n,
                    &mut offset
                ),
                S_OK
            );
            assert_eq!((n.read_unaligned(), offset.du, offset.dv), (14, 1, 2));
            assert_eq!(ScriptFreeCache(&mut handle), S_OK);
            assert!(handle.is_null());
            let mut stale = old;
            assert_eq!(
                alternate(0, &mut stale, null(), LATIN, 0, SALT, 5, 3, out, n),
                E_INVALIDARG
            );
            assert_eq!(ScriptFreeCache(&mut stale), E_INVALIDARG);
        }
    }

    #[test]
    fn wine12_selected_font_tags_validate_arguments_and_survive_dc_release() {
        unsafe {
            let dc = gdi32::CreateCompatibleDC(0);
            assert_ne!(dc, 0);
            let mut handle = null_mut();
            let mut tags = [0u32; 1024];
            let mut n = -1;
            assert_eq!(
                ScriptGetFontScriptTags(dc, &mut handle, null(), 0, tags.as_mut_ptr(), &mut n),
                E_INVALIDARG
            );
            assert_eq!(
                ScriptGetFontScriptTags(dc, &mut handle, null(), 1, null_mut(), &mut n),
                E_INVALIDARG
            );
            assert_eq!(
                ScriptGetFontScriptTags(0, &mut handle, null(), 1, tags.as_mut_ptr(), &mut n),
                E_PENDING
            );
            assert!(handle.is_null());
            assert_eq!(n, -1);
            let layout = Layout::load(dc).unwrap();
            let actual = layout.tags(Query::Scripts, None).unwrap();
            assert_eq!(
                ScriptGetFontScriptTags(dc, &mut handle, null(), 1024, tags.as_mut_ptr(), &mut n),
                S_OK
            );
            assert_eq!(&tags[..n as usize], actual.as_slice());
            assert!(!handle.is_null());
            assert_ne!(gdi32::DeleteDC(dc), 0);
            assert_eq!(
                ScriptGetFontLanguageTags(
                    0,
                    &mut handle,
                    null(),
                    0,
                    1024,
                    tags.as_mut_ptr(),
                    &mut n
                ),
                S_OK
            );
            assert_eq!(n, 0);
            assert_eq!(
                ScriptGetFontFeatureTags(
                    0,
                    &mut handle,
                    null(),
                    0,
                    0,
                    1024,
                    tags.as_mut_ptr(),
                    &mut n
                ),
                S_OK
            );
            assert_eq!(n, 0);
            assert_eq!(ScriptFreeCache(&mut handle), S_OK);
            assert!(handle.is_null());
        }
    }
}
