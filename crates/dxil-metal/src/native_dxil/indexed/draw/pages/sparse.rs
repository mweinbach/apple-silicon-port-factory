//! Sparse record selection for the checked entry. The preceding compute
//! dispatch proved ownership of a nonempty, immutable directory, its root
//! and views. Keep each selection's separate declaration interval, presence
//! test, fault order and explicit null. No dense table can reach this code.
use super::super::{slot, ShaderStage, TAG};
use std::fmt::Write;

#[derive(Clone, Copy)]
pub(in crate::native_dxil::indexed::draw) struct Sparse {
    pub base: u32,
    pub last_page: u32,
}

impl Sparse {
    pub fn new(base: u32, width: u32) -> Option<Self> {
        let last = width.checked_sub(1)?;
        base.checked_add(last)?;
        Some(Self {
            base,
            last_page: last >> 5,
        })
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
