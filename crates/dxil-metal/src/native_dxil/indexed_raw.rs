//! Raw word reads in the shared checked compute ABI. Keep the historical
//! names and layout for raw-only cache entries and capture consumers.
use super::{bindings::Plan, indexed, ir::Shader, ResourceAccess, Result};
use std::fmt::Write;

pub use indexed::{Dispatch, Page, FAILED, MARKER, STARTED};
pub(super) mod vote;

#[derive(Clone, Copy)]
#[repr(C)]
pub struct View {
    pub address: u64,
    pub bytes: u64,
}

pub fn contract(rows: &[ResourceAccess]) -> Result<Option<&ResourceAccess>> {
    Ok(indexed::contract(rows)?.filter(|a| a.guarded_raw))
}

pub(super) fn declaration(s: &mut String) {
    writeln!(
        s,
        "struct PFRawView {{ device uint* data; ulong bytes; }};
static_assert(sizeof(PFRawView) == {}, \"indexed raw ABI\");
inline bool pf_raw_view(constant PFIndexedDispatch* d, uint i, thread PFRawView& view) {{
    uint slot;
    bool empty;
    if (!pf_indexed_slot(d, i, slot, empty)) return false;
    if (empty) {{
        view = PFRawView{{nullptr, 0ul}};
        return true;
    }}
    view = reinterpret_cast<constant PFRawView*>(d->views)[slot];
    return true;
}}",
        size_of::<View>()
    )
    .unwrap();
}

pub(super) fn select(s: &mut String, a: &ResourceAccess) -> Result<()> {
    let slot = super::arrays::table(a, "PFBuffer")?;
    writeln!(
        s,
        "    }} else if (pf_indexed != nullptr && pf_indexed->pages != nullptr) {{
      denied = !pf_raw_view(pf_indexed, relative, pf_selected);
    }} else {{
      constant PFBuffer& slot = {slot};
      pf_selected.data = slot.data;
      pf_selected.bytes = uint(slot.meta);"
    )
    .unwrap();
    Ok(())
}
