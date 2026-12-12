//! Sparse record selection for the checked entry. The preceding compute
//! dispatch proved ownership of a nonempty, immutable directory, its root
//! and views. Keep each selection's separate declaration interval, presence
//! test, fault order and explicit null. No dense table can reach this code.
use super::super::{slot, ShaderStage, TAG};
use super::{groups, Optimization, PageRuns, Passes};
use std::fmt::Write;

#[derive(Clone, Copy)]
pub(in crate::native_dxil::indexed::draw) struct Sparse {
    pub base: u32,
    pub last_page: u32,
    pub(super) prefixes: bool,
    pub(super) priority: bool,
    pub(super) offsets: bool,
}

impl PageRuns {
    pub(in crate::native_dxil::indexed::draw) fn sparse(
        &self,
        base: u32,
        width: u32,
        passes: &Passes,
    ) -> Option<Sparse> {
        let last = width.checked_sub(1)?;
        base.checked_add(last)?;
        // A visited non-null slot is in 1..=width. A rejected lookup
        // addresses only the reserved slot zero. The sparse record has
        // three ulong words. Do not narrow the base pointer or a dense
        // table's start, which can be far larger than this interval.
        Some(Sparse {
            base,
            last_page: last >> 5,
            prefixes: passes.prepared_prefixes
                && self.prefix_origin.is_none()
                && !self.sites.is_empty(),
            priority: passes.prepared_priority
                && self.groups.steps.iter().any(|(id, step)| {
                    matches!(step, groups::Step::Check { .. }) && !self.groups.runs.contains_key(id)
                }),
            offsets: passes.prepared_offsets && width.checked_mul(3).is_some(),
        })
    }

    pub(in crate::native_dxil::indexed::draw) fn record_offset(&self) -> &'static str {
        if self.prepared.is_some_and(|p| p.offsets) {
            "ulong(3u * uint(pf_index))"
        } else {
            "3ul * pf_index"
        }
    }
}

impl Sparse {
    pub fn report(self, changes: &mut Vec<Optimization>) {
        for (enabled, pass, reason) in [
            (
                self.prefixes,
                "prepared_prefixes",
                "share the aligned prefix rank of each sparse page",
            ),
            (
                self.priority,
                "prepared_priority",
                "resolve the ordered tail of missing page bits with a bit scan",
            ),
            (
                self.offsets,
                "prepared_offsets",
                "the checked record stride fits in a 32-bit word offset",
            ),
        ] {
            if enabled {
                changes.push(Optimization {
                    pass,
                    block: 0,
                    instruction: None,
                    value: None,
                    reason: reason.into(),
                });
            }
        }
    }

    pub fn prologue(self, s: &mut String) {
        let directory = slot(ShaderStage::Fragment, true);
        let base = self.base;
        writeln!(
            s,
            "  constant PFIndexedDispatch* pf_textures =
      reinterpret_cast<constant PFIndexedDispatch*>(pf_tag - {TAG}ul) + {directory};
  root = pf_textures->original;
  const uint pf_texture_base = {base}u;
  constant ulong* pf_texture_slot;
  constant ulong* pf_records = pf_textures->views;
  constant PFIndexedPage* pf_pages = pf_textures->pages;"
        )
        .unwrap();
    }

    pub fn helpers(self, s: &mut String) {
        // The host allocates ceil(width / 32) complete pages. Clamp only
        // the metadata load. A wrapped subtraction, a hole or a failed
        // group selects the valid inert record before pointer arithmetic.
        // The original fault branch still runs before any texture use.
        let last = self.last_page;
        writeln!(
            s,
            "inline PFIndexedPage pf_ready_page(constant PFIndexedPage* pages, uint i) {{
    return pages[min(i >> 5, {last}u)];
}}
inline ulong pf_ready_record(PFIndexedPage page, uint shift, bool allowed) {{
    uint prior = (1u << shift) - 1u;
    uint slot = page.first + popcount(page.mask & prior);
    uint live = (page.mask & ~page.nulls) >> shift;
    return ulong(slot * (live & uint(allowed)));
}}
inline bool pf_ready_slot(constant PFIndexedPage* pages, uint i, bool fits, thread ulong& record) {{
    PFIndexedPage page = pf_ready_page(pages, i);
    uint shift = i & 31u;
    record = pf_ready_record(page, shift, fits);
    return fits & (((page.mask | page.nulls) & (1u << shift)) != 0u);
}}"
        )
        .unwrap();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn word_offsets_apply_only_to_bounded_checked_slots() {
        let passes = Passes {
            prepared_offsets: true,
            ..Passes::NONE
        };
        let mut runs = PageRuns::default();
        let limit = u32::MAX / 3;
        assert!(runs.sparse(0, 0, &passes).is_none());
        assert!(runs.sparse(u32::MAX, 2, &passes).is_none());
        assert_eq!(runs.record_offset(), "3ul * pf_index");
        for width in [1, 32, 1 << 20, limit, limit + 1, u32::MAX] {
            runs.prepared = runs.sparse(0, width, &passes);
            let small = width <= limit;
            assert_eq!(runs.prepared.unwrap().offsets, small);
            assert_eq!(
                runs.record_offset(),
                if small {
                    "ulong(3u * uint(pf_index))"
                } else {
                    "3ul * pf_index"
                }
            );
        }
        runs.prepared = runs.sparse(u32::MAX, 1, &Passes::NONE);
        assert_eq!(runs.record_offset(), "3ul * pf_index");
    }
}
