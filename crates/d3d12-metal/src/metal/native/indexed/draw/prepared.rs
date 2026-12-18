//! One private route per logical draw. Reset it under the queue's recording
//! claim, retain it through completion, and never inspect the guest grid on
//! the CPU. Earlier work may generate it and later work may overwrite it.
use super::{Arguments, Region};
use crate::metal::native::{guarded, GroupKind, Plan, Step};
use dxil_metal::native_dxil::indexed::draw::prepared::Route;
use std::sync::Arc;

pub(super) struct Output(Region);

impl Output {
    fn ptr(&self) -> Result<*mut Route, String> {
        Ok(self.0.ptr(0, size_of::<Route>())?.cast())
    }

    pub(super) fn reset(&self) -> Result<(), String> {
        // SAFETY: This admission attempt has exclusive use of the region.
        // A zero version never passes the completion check.
        unsafe { self.ptr()?.write_unaligned(Route::default()) };
        Ok(())
    }
}

struct Report {
    arguments: Arc<Arguments>,
    fragment: u128,
}

impl guarded::Report for Report {
    fn check(&self) -> Result<(), String> {
        let output = self
            .arguments
            .filters
            .as_ref()
            .ok_or("missing fragment filter route")?;
        // SAFETY: The callback follows GPU completion, owning the recording
        // and its private region through the final read.
        let value = unsafe { output.ptr()?.read_unaligned() };
        // Only the shape can be checked here. Tests compare all six grid
        // words to an independent input with guards on both sides.
        let grid = if value.reason == 0 {
            value.selected
        } else {
            value.ordinary
        };
        let selected = value
            .selection(grid)
            .ok_or_else(|| format!("invalid fragment filter route {value:?}"))?;
        use crate::metal::encstats::{self, c};
        // A rounded per-frame average can hide rare selections and
        // declines. Report only completed, validated grids. A selected
        // grid need not have produced any visible fragments.
        if encstats::active() {
            log::debug!(
                target: "d3d::fragment_filters",
                "shader={:032x} selected={selected} reason={} grid={grid:?}",
                self.fragment,
                value.reason,
            );
        }
        encstats::inc(if selected {
            &c::fragment_filter_selected
        } else {
            // Version 1 reason 14 means the walk saw no sampled mip.
            // Count only completed, validated ordinary routes.
            if value.reason == 14 {
                encstats::inc(&c::fragment_filter_no_live_mips);
            }
            &c::fragment_filter_ordinary
        });
        Ok(())
    }
}

impl Arguments {
    pub(super) fn publish_filters(self: &Arc<Self>, keep: &mut super::Pins, fragment: u128) {
        if self.filters.is_some() {
            keep.reports.push(Box::new(Report {
                arguments: self.clone(),
                fragment,
            }));
        }
    }
}

impl Plan {
    /// Never attach an output to a different root, a shared recording or a
    /// group that can expand into multiple indirect draws.
    pub(in crate::metal) fn filter_output(&mut self, root: u64) -> Option<u64> {
        let Step::Group(group) = self.steps.last_mut()? else {
            return None;
        };
        if !matches!(group.kind, GroupKind::Graphics { indexed: false, .. })
            || group.end != self.checks.len()
            || group.input_end != self.inputs.len()
        {
            return None;
        }
        let args = Arc::get_mut(group.draw.as_mut()?)?;
        if root == 0
            || args.buffer.address() != root
            || args.visibility.is_some()
            || args.filters.is_some()
        {
            return None;
        }
        let record = crate::metal::native::storage::reserve_shared(size_of::<Route>()).ok()?;
        let address = record.address();
        if address == 0 || address & 15 != 0 {
            return None;
        }
        address.checked_add(size_of::<Route>() as u64)?;
        args.filters = Some(Output(record));
        Some(address)
    }
}
