//! Keep the texture allocation when only leading holes or explicit nulls
//! disappear. The rebased table still has its own pages, checks and report.
use super::{
    pack, Exclusions, IndexedBlock, IndexedPlacements, Packed, Page, Pins, Selection, Slot, Table,
};
use dxil_metal::native_dxil::indexed::heap::{LIVE_READ, NULL_READ};
use std::sync::Arc;

pub(super) struct Records {
    original: Arc<Packed>,
    placed: IndexedPlacements,
}

// Real records are packed in increasing slot order, after explicit null
// record zero. Dropping no live slot preserves the rank of every record,
// including duplicates. Only page boundaries and null masks can change.
fn pages(count: usize, nulls: &[(u32, u32)], rows: &[(u32, u32)]) -> Vec<Page> {
    let mut out = vec![Page::default(); count];
    for &(page, bits) in nulls {
        out[page as usize].nulls = bits;
    }
    for (n, &(i, _)) in rows.iter().enumerate() {
        let p = &mut out[(i / 32) as usize];
        if p.mask == 0 {
            p.first = n as u32 + 1;
        }
        p.mask |= 1 << (i % 32);
    }
    out
}

impl Records {
    pub(super) fn retain(wide: &Table<'_>, skip: u32) -> Option<Self> {
        // Only the last complete placement check supplies a reusable
        // set of owners. Require all views to have passed its exclusions.
        let last = wide.last.as_ref()?;
        if !last.packed.denied.is_empty() || last.blocked.iter().any(Option::is_some) {
            return None;
        }
        // Flatten chains. A child never needs an intermediate page buffer.
        let origin = last.packed.records.as_ref().unwrap_or(&last.packed);
        Some(Self {
            original: origin.clone(),
            placed: last.placed.shifted(skip)?,
        })
    }

    pub(super) fn select(
        mut self,
        table: &Table<'_>,
        index: u32,
        keep: &mut Pins,
        excluded: Exclusions,
        blocked: Vec<Option<IndexedBlock>>,
    ) -> Result<Selection, String> {
        self.placed.replay(index, keep)?;
        let pages = pages(table.page_count, &table.nulls, &table.rows);
        let reads = if table.rows.is_empty() { 0 } else { LIVE_READ }
            | if table.nulls.is_empty() { 0 } else { NULL_READ };
        let mut packed = pack::<Slot>(&pages, &[], table.denied.clone(), reads)?;
        packed.views = self.original.views;
        packed.records = Some(self.original);
        Ok(Selection {
            excluded,
            blocked,
            packed: Arc::new(packed),
            placed: self.placed,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn projected_pages_preserve_absolute_record_numbers() {
        // Multiple slots can share a publication but still occupy separate
        // payload records. Compare ranks against a scalar, slot-wise walk.
        for n in [1u32, 31, 32, 33, 65, 4097] {
            let mut rows = Vec::new();
            let mut nulls = Vec::new();
            for i in 0..n {
                if i % 7 < 3 {
                    rows.push((i, i % 2));
                }
            }
            for p in 0..n.div_ceil(32) {
                let mut bits = 0u32;
                for i in p * 32..((p + 1) * 32).min(n) {
                    if i % 7 == 4 {
                        bits |= 1 << (i % 32);
                    }
                }
                if bits != 0 {
                    nulls.push((p, bits));
                }
            }
            let table = pages(n.div_ceil(32) as usize, &nulls, &rows);
            let mut next = 1;
            for i in 0..n {
                let p = &table[(i / 32) as usize];
                let bit = 1u32 << (i % 32);
                assert_eq!(p.nulls & bit != 0, i % 7 == 4);
                assert_eq!(p.mask & bit != 0, i % 7 < 3);
                if p.mask & bit != 0 {
                    assert_eq!(p.first + (p.mask & (bit - 1)).count_ones(), next);
                    next += 1;
                }
            }
        }
        let empty = pages(1, &[(0, 7)], &[]);
        assert_eq!((empty[0].mask, empty[0].nulls, empty[0].first), (0, 7, 0));
    }
}
